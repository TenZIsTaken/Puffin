//! One device-visible record for mesh and pixel stages. Single indirect
//! mesh dispatches with unmodified payloads can opt into page records too.
//! Original state preparation and view lifetime work always run. Only the
//! publication of the two user-data blocks changes.
use super::{
    BindTrace, BundlePlan, GraphicsState, HostPipeline, RectMode, SrvTarget, Stage,
    USER_DATA_SPACE, code_bytes, mesh_pipeline, root_param_dwords, root_signature,
};
use crate::host::HostList;
use crate::pipeline::{Dxil, Translated, blobs};
use crate::shader_cache::TranslationMode;
use larp_shader::{HwStage, emit};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;
pub(crate) mod raw;
mod packed;

static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

pub(crate) fn report() {
    if spec().is_empty() {
        return;
    }
    raw::report();
    let counts = STATS.each_ref().map(|c| c.swap(0, Relaxed));
    tracing::info!(
        ?counts,
        "draw records candidates, PSOs, reservations, fallbacks, publications (LARP_DRAW_RECORDS)"
    );
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
enum Mode {
    Cbv,
    Inline,
    Packed,
    Relative,
    Fixed,
    Fed,
    SlotZero,
    Common,
    Biased,
    BiasedCommon,
    Pages,
    Joint,
}

fn select(spec: &str, hash: &str, pixel: &str) -> Option<Mode> {
    let (head, filter) = spec.split_once(':').unwrap_or((spec, "1"));
    let (mode, filter) = match head {
        "inline" => (Mode::Inline, filter),
        "packed" if filter.contains('+') => (Mode::Packed, filter),
        "relative" if filter.contains('+') => (Mode::Relative, filter),
        "fixed" => (Mode::Fixed, filter),
        "fed" => (Mode::Fed, filter),
        "fed0" => (Mode::SlotZero, filter),
        "common" => (Mode::Common, filter),
        "biased" => (Mode::Biased, filter),
        "biased-common" => (Mode::BiasedCommon, filter),
        "pages" if filter.contains('+') => (Mode::Pages, filter),
        "joint" if filter.contains('+') => (Mode::Joint, filter),
        _ if !spec.contains(':') => (Mode::Cbv, spec),
        _ => return None,
    };
    if filter == "1" {
        return Some(mode);
    }
    let is_pair = filter.contains('+');
    let mut matched = false;
    let valid = |s: &str| {
        s.len() == 16
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    };
    for term in filter.split(',') {
        if is_pair {
            let (ms, ps) = term.split_once('+')?;
            if !valid(ms) || !valid(ps) {
                return None;
            }
            matched |= ms == hash && ps == pixel;
        } else {
            if !valid(term) {
                return None;
            }
            matched |= term == hash;
        }
    }
    matched.then_some(mode)
}

fn spec() -> &'static str {
    static SPEC: OnceLock<String> = OnceLock::new();
    SPEC.get_or_init(|| {
        if larp_core::host::on_wine() {
            return String::new();
        }
        let value = std::env::var("LARP_DRAW_RECORDS").unwrap_or_default();
        if !value.is_empty() && std::env::var_os("LARP_ROOT_REPLAY_CAPTURE").is_some() {
            tracing::warn!(
                "root replay capture requires ordinary bindings, disabling draw records"
            );
            return String::new();
        }
        value
    })
}

pub(super) fn enabled(hash: &str, pixel: &str) -> bool {
    select(spec(), hash, pixel).is_some()
}

// Both ordinary caches include the exact maximum byte count. Avoid COM
// queries and cache entries for any size no installed page PSO requests.
// This is only a hint. Racing a newly registered size can at worst miss
// an optional proof and cause an ordinary bind.
struct PageSizes([AtomicU64; 256]);
static PAGE_SIZES: PageSizes = PageSizes([const { AtomicU64::new(0) }; 256]);

impl PageSizes {
    fn bit(&self, bytes: u32) -> Option<(&AtomicU64, u64)> {
        if !bytes.is_multiple_of(4) {
            return None;
        }
        let index = (bytes / 4).checked_sub(1)?;
        Some((self.0.get((index / 64) as usize)?, 1 << (index % 64)))
    }

    fn add(&self, bytes: u32) {
        if let Some((word, mask)) = self.bit(bytes) {
            word.fetch_or(mask, Relaxed);
        }
    }
}

pub(crate) fn page_size_requested(bytes: u32) -> bool {
    PAGE_SIZES.bit(bytes).is_some_and(|(word, mask)| word.load(Relaxed) & mask != 0)
}

// Share work across PSOs with identical shader inputs, including cold
// startup workers that reach the same pair concurrently. A mandatory link
// can change instructions without affecting any binding metadata.
#[derive(Clone, Copy, Eq, PartialEq, Hash)]
struct Key {
    source: [u8; 32],
    selected: [u8; 32],
    mode: TranslationMode,
    linked: bool,
    fixed: bool,
    offset: u32,
    raw: Option<raw::Selection>,
}

#[derive(Clone)]
enum Product {
    Verified,
    Code(Dxil),
}

struct Entry {
    owner: Weak<Translated>,
    result: OnceLock<Option<Product>>,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<Key, Arc<Entry>>,
    packed: HashMap<[packed::Identity; 2], Arc<packed::Slot>>,
    bytes: usize,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);
const LIMIT: usize = 16 << 20;
const KEYS: usize = 4096;

pub(in crate::pipeline) fn clear() -> u64 {
    let old = std::mem::take(&mut *CACHE.lock().unwrap_or_else(|e| e.into_inner()));
    old.bytes as u64
}

fn compile(
    stage: &Stage,
    selected: &[u8],
    offset: u32,
    link: Option<&(Dxil, Dxil)>,
    fixed: bool,
    raw: Option<raw::Selection>,
) -> Option<Product> {
    let source = &stage.shader.container;
    let t = stage.translated();
    if source.is_empty() || selected.is_empty() || (fixed && link.is_some()) {
        return None;
    }
    let key = Key {
        source: *blake3::hash(source).as_bytes(),
        selected: *blake3::hash(selected).as_bytes(),
        mode: t.mode,
        linked: link.is_some(),
        fixed,
        offset,
        raw,
    };
    let make = || {
        t.mode.scoped(|| {
            if offset == 0 {
                let bytes = match link {
                    Some((m, p)) => emit::verified_linked_prefix(source, &t.host, m, p),
                    None => emit::verified_packet_prefix(source, &t.host),
                }?;
                if bytes != selected {
                    return None;
                }
                if !fixed {
                    return Some(Product::Verified);
                }
                let changed = emit::fixed_packet_stage(source, &t.host, 0)?;
                return (changed != bytes).then(|| Product::Code(changed.into()));
            }
            let ordinary = if link.is_some() {
                emit::link_pixel(source, false, false).ok()?
            } else {
                emit::translate(source).ok()?
            };
            if t.matching_dxil(ordinary)? != selected {
                return None;
            }
            if let Some(selection) = raw {
                let project = if selection.pages {
                    emit::project_page_pixel
                } else if selection.biased {
                    emit::project_biased_pixel
                } else {
                    emit::project_fed_pixel
                };
                let bytes = project(
                    source,
                    &t.host,
                    offset,
                    link.is_some(),
                    &selection.registers(),
                    selection.heap,
                )?;
                return (bytes != selected).then(|| Product::Code(bytes.into()));
            }
            let bytes = if link.is_some() {
                emit::relocate_linked_pixel(source, &t.host, offset)
            } else {
                emit::relocate_pixel(source, &t.host, offset)
            }?;
            if bytes == selected {
                return None;
            }
            if fixed {
                let changed = emit::fixed_packet_stage(source, &t.host, offset)?;
                return (changed != bytes && changed != selected)
                    .then(|| Product::Code(changed.into()));
            }
            Some(Product::Code(bytes.into()))
        })
    };
    let entry = {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = cache.entries.get(&key) {
            if !std::ptr::eq(existing.owner.as_ptr(), t) {
                drop(cache);
                return make();
            }
            existing.clone()
        } else {
            if cache.entries.len() + cache.packed.len() >= KEYS {
                drop(cache);
                return make();
            }
            let entry = Arc::new(Entry {
                owner: Arc::downgrade(&stage.plan.translation),
                result: OnceLock::new(),
            });
            cache.entries.insert(key, entry.clone());
            entry
        }
    };
    entry
        .result
        .get_or_init(|| {
            let product = make();
            if let Some(Product::Code(bytes)) = &product {
                let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
                // An intervening pressure trim may have replaced this entry.
                if cache
                    .entries
                    .get(&key)
                    .is_some_and(|v| Arc::ptr_eq(v, &entry))
                {
                    if bytes.len() <= LIMIT - cache.bytes {
                        cache.bytes += bytes.len();
                    } else {
                        cache.entries.remove(&key);
                    }
                }
            }
            product
        })
        .clone()
}

pub(crate) struct Pair {
    pub(crate) pipeline: HostPipeline,
    pub(crate) raw: Option<Box<raw::Alternate>>,
    packing: Option<Arc<packed::Packing>>,
    widths: [u32; 2],
    mode: Mode,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Publication<'a> {
    Cbv(u64),
    Inline(&'a [u32]),
}

/// A cut of the recording list's upload space. The caller uses the pointer
/// only under the recording lock, before returning from bind.
pub(crate) struct Write<'a> {
    gpu: u64,
    target: *mut u8,
    packing: Option<&'a packed::Packing>,
    widths: [u32; 2],
    stage: usize,
    _list: std::marker::PhantomData<(&'a HostList, &'a mut [u32; 64])>,
}

impl Pair {
    pub(crate) fn single_indirect(&self) -> bool {
        self.pipeline.table_sibling.is_none()
            && ((self.mode == Mode::Pages && self.raw.is_some())
                || (matches!(self.mode, Mode::Packed | Mode::Relative)
                    && self.packing.is_some() && self.raw.is_none()))
    }

    pub(crate) fn reserve<'a>(
        &'a self,
        list: &'a HostList,
        inline: &'a mut std::mem::MaybeUninit<[u32; 64]>,
    ) -> Option<Write<'a>> {
        let (gpu, target) = if matches!(self.mode, Mode::Inline | Mode::Packed | Mode::Relative) {
            (0, inline.as_mut_ptr().cast())
        } else if let Some(cut) = list
            .record_cut()
            .filter(|(address, ptr)| *address != 0 && *address % 256 == 0 && !ptr.is_null())
        {
            cut
        } else {
            if crate::cardzones::draws_by_pipeline() {
                STATS[3].fetch_add(1, Relaxed);
            }
            return None;
        };
        if crate::cardzones::draws_by_pipeline() {
            STATS[2].fetch_add(1, Relaxed);
        }
        Some(Write {
            gpu,
            target,
            widths: self.widths,
            packing: self.packing.as_deref(),
            stage: 0,
            _list: std::marker::PhantomData,
        })
    }
}

#[cfg(test)]
pub(crate) fn test_write(list: &HostList, widths: [u32; 2]) -> Option<Write<'_>> {
    let used = widths[0].checked_add(widths[1])?;
    if used > 64 || widths.iter().any(|w| *w == 0 || w % 4 != 0) {
        return None;
    }
    let (gpu, target) = list.record_cut()?;
    Some(Write {
        gpu,
        target,
        widths,
        packing: None,
        stage: 0,
        _list: std::marker::PhantomData,
    })
}

impl<'a> Write<'a> {
    pub(crate) fn append(&mut self, values: &[u32]) -> bool {
        let Some(&width) = self.widths.get(self.stage) else {
            return false;
        };
        if values.len() != width as usize {
            return false;
        }
        if let Some(plan) = self.packing {
            let words = plan.width as usize;
            // SAFETY: packed reservations borrow only the caller's aligned
            // stack block. Initialize the entire joint root before creating
            // its first slice. Both independent scatters preserve padding.
            let target = unsafe {
                if self.stage == 0 {
                    self.target.cast::<u32>().write_bytes(0, words);
                }
                std::slice::from_raw_parts_mut(self.target.cast::<u32>(), words)
            };
            plan.fill(self.stage, values, target);
            self.stage += 1;
            return true;
        }
        let offset = if self.stage == 0 {
            0
        } else {
            self.widths[0] as usize * 4
        };
        let size = std::mem::size_of_val(values);
        if offset + size > 256 {
            return false;
        }
        // SAFETY: reserve borrowed 256 aligned bytes from the list or the
        // caller. Only write two complete, disjoint shader input blocks.
        unsafe {
            std::ptr::copy_nonoverlapping(
                values.as_ptr().cast::<u8>(),
                self.target.add(offset),
                size,
            )
        };
        self.stage += 1;
        true
    }

    pub(crate) fn finish(self) -> Option<Publication<'a>> {
        if self.stage != 2 {
            return None;
        }
        if crate::cardzones::draws_by_pipeline() {
            STATS[4].fetch_add(1, Relaxed);
        }
        if self.gpu != 0 {
            return Some(Publication::Cbv(self.gpu));
        }
        let words = self.packing.map_or_else(|| self.widths.iter().sum::<u32>(), |p| p.width) as usize;
        // SAFETY: only the stack variant has address zero. Its exclusive
        // borrow outlives the slice and both append calls initialized the
        // complete span, including both stages' padding.
        Some(Publication::Inline(unsafe {
            std::slice::from_raw_parts(self.target.cast(), words)
        }))
    }
}

#[derive(Clone, Copy)]
struct Layout {
    removed: u32,
    count: u32,
    widths: [u32; 2],
}
impl Layout {
    fn new(params: &[D3D12_ROOT_PARAMETER1], slots: [(u32, u32); 2]) -> Option<Self> {
        let [(first, m), (second, p)] = slots;
        if first != 0
            || second == 0
            || m == 0
            || p == 0
            || m % 4 != 0
            || p % 4 != 0
            || m.checked_add(p)? > 64
            || root_param_dwords(params) > emit::ROOT_SIGNATURE_DWORDS
        {
            return None;
        }
        for ((slot, width), vis) in slots
            .into_iter()
            .zip([D3D12_SHADER_VISIBILITY_MESH, D3D12_SHADER_VISIBILITY_PIXEL])
        {
            let value = params.get(slot as usize)?;
            if value.ParameterType != D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS
                || value.ShaderVisibility != vis
            {
                return None;
            }
            // SAFETY: only the checked constants member.
            let c = unsafe { value.Anonymous.Constants };
            if (c.ShaderRegister, c.RegisterSpace, c.Num32BitValues) != (0, USER_DATA_SPACE, width)
            {
                return None;
            }
        }
        Some(Self {
            removed: second,
            count: params.len().try_into().ok()?,
            widths: [m, p],
        })
    }

    fn params(
        &self,
        params: &[D3D12_ROOT_PARAMETER1],
        mode: Mode,
    ) -> Option<Vec<D3D12_ROOT_PARAMETER1>> {
        let mut out = params.to_vec();
        out.remove(self.removed as usize);
        if mode == Mode::Inline {
            out[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
            out[0].Anonymous.Constants.Num32BitValues = self.widths.iter().sum();
            return (root_param_dwords(&out) == root_param_dwords(params)).then_some(out);
        }
        out[0] = D3D12_ROOT_PARAMETER1 {
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                    ShaderRegister: 0,
                    RegisterSpace: USER_DATA_SPACE,
                    Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE,
                },
            },
        };
        let expected = root_param_dwords(params) - self.widths.iter().sum::<u32>() + 2;
        (root_param_dwords(&out) == expected && expected <= emit::ROOT_SIGNATURE_DWORDS)
            .then_some(out)
    }

    fn index(&self, n: u32) -> Option<u32> {
        (n != 0 && n != self.removed && n < self.count).then(|| n - u32::from(n > self.removed))
    }

    fn stage(&self, s: &Stage) -> Option<Stage> {
        // Generate independent per-PSO binding programs. Their indices are
        // indices of the final signature, never offsets at execution time.
        let map = |n| self.index(n);
        let bundle = |b: &BundlePlan| {
            Some(BundlePlan {
                param: map(b.param)?,
                count: b.count,
                entries: b.entries.clone(),
            })
        };
        let views = |v: &[(u8, u32)]| {
            v.iter()
                .map(|&(a, i)| Some((a, map(i)?)))
                .collect::<Option<Vec<_>>>()
        };
        Some(Stage {
            shader: s.shader.clone(),
            user_data: Some((0, s.user_data?.1)),
            root_cbvs: views(&s.root_cbvs)?,
            root_srvs: views(&s.root_srvs)?,
            root_uavs: views(&s.root_uavs)?,
            promoted_cbvs: s
                .promoted_cbvs
                .iter()
                .map(|&(a, b, i)| Some((a, b, map(i)?)))
                .collect::<Option<_>>()?,
            promoted_srvs: s
                .promoted_srvs
                .iter()
                .map(|&(a, b, c, d, i)| Some((a, b, c, d, map(i)?)))
                .collect::<Option<_>>()?,
            promoted_table_srvs: s
                .promoted_table_srvs
                .iter()
                .map(|&(a, b, c, d, t)| {
                    Some((
                        a,
                        b,
                        c,
                        d,
                        match t {
                            SrvTarget::Table(i) => SrvTarget::Table(map(i)?),
                            SrvTarget::Word(n) => SrvTarget::Word(n),
                        },
                    ))
                })
                .collect::<Option<_>>()?,
            promoted_bundle: match &s.promoted_bundle {
                Some(b) => Some(bundle(b)?),
                None => None,
            },
            promoted_samplers: s
                .promoted_samplers
                .iter()
                .map(|&(a, b, c, i)| Some((a, b, c, map(i)?)))
                .collect::<Option<_>>()?,
            promoted_table_uavs: s
                .promoted_table_uavs
                .iter()
                .map(|&(a, b, c, d, i)| Some((a, b, c, d, map(i)?)))
                .collect::<Option<_>>()?,
            promoted_uav_bundle: match &s.promoted_uav_bundle {
                Some(b) => Some(bundle(b)?),
                None => None,
            },
            walks_listed: s.walks_listed,
            heap_structures: s.heap_structures,
            quad: s.quad,
            fallback: s.fallback,
            lean: s.lean,
            plan: s.plan.translation.plan(),
        })
    }
}
#[allow(clippy::too_many_arguments)]
pub(super) fn build(
    device: &ID3D12Device,
    base: &HostPipeline,
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    flags: D3D12_ROOT_SIGNATURE_FLAGS,
    places: &[u8],
    state: &str,
    ms: D3D12_SHADER_BYTECODE,
    ps: D3D12_SHADER_BYTECODE,
    g: &GraphicsState,
    mask: u32,
    depth: bool,
    link: Option<&(Dxil, Dxil)>,
) -> Option<Box<Pair>> {
    let [m, p] = base.stages.as_slice() else {
        return None;
    };
    let mode = select(spec(), &m.shader.hash, &p.shader.hash)?;
    if !base.mesh
        || base.compute
        || base.quad_stage
        || base.table_sibling.is_some()
        || base.grade.is_some()
        || base.stages.iter().any(|s| {
            let t = s.translated();
            s.quad
                || s.fallback
                || s.lean
                || t.replaced
                || t.mode.quad
                || t.mode.unpromoted
                || s.user_data.map(|v| v.1) != Some(t.host.user_data_dwords())
        })
    {
        return None;
    }
    let layout = Layout::new(params, [m.user_data?, p.user_data?])?;
    let a = m.translated();
    let b = p.translated();
    if a.host.stage != HwStage::Ms || b.host.stage != HwStage::Ps {
        return None;
    }
    STATS[0].fetch_add(1, Relaxed);
    let fixed = mode == Mode::Fixed;
    let packed = if matches!(mode, Mode::Packed | Mode::Relative) {
        if link.is_some() {
            return None;
        }
        let pair = packed::compile([m, p], [code_bytes(&ms), code_bytes(&ps)], layout.widths, mode == Mode::Relative)?;
        #[cfg(test)]
        if let Some(dir) = std::env::var_os("LARP_TEST_INLINE_DIR") {
            let stem = format!("{}.{}", m.shader.hash, p.shader.hash);
            for (i, (tag, ordinary)) in [("ms", code_bytes(&ms)), ("ps", code_bytes(&ps))].into_iter().enumerate() {
                for (arm, bytes) in [("base", ordinary), ("packed", pair.code[i].as_ref())] {
                    let path = std::path::Path::new(&dir).join(format!("{stem}.{tag}.{arm}.dxil"));
                    assert!(std::fs::read(&path).unwrap() == bytes, "different packed shader at {path:?}");
                }
            }
            eprintln!("inline shaders matched {stem} widths={:?} packed={}", layout.widths, pair.plan.width);
        }
        Some(pair)
    } else {
        None
    };
    let geometry = match &packed {
        Some(pair) => Product::Code(pair.code[0].clone()),
        None => compile(m, code_bytes(&ms), 0, link, fixed, None)?,
    };
    let ms = match &geometry {
        Product::Verified if !fixed => ms,
        Product::Code(bytes) if fixed || packed.is_some() => D3D12_SHADER_BYTECODE {
            pShaderBytecode: bytes.as_ptr().cast(),
            BytecodeLength: bytes.len(),
        },
        _ => return None,
    };
    // The shared CBV need not overlap the end of the mesh data with
    // the first pixel row. Put the verified table words into that space.
    // Both pixel binaries start at the same new boundary, even if the
    // table mirror or a pixel view is unavailable at execution time.
    let mut widths = layout.widths;
    let mut stages = vec![layout.stage(m)?, layout.stage(p)?];
    let projection = if mode == Mode::Joint {
        if link.is_some() {
            return None;
        }
        let projected = super::table_sibling::compile(m, code_bytes(&ms))?;
        let table = raw::Table::new(
            a.host.user_data.len(),
            widths,
            projected.width,
            &projected.entries,
        )?;
        widths[0] = projected.width;
        stages[0].user_data = Some((0, widths[0]));
        Some((projected, table))
    } else {
        None
    };
    let (data, mut args) = if let Some(pair) = &packed {
        (pair.code[1].clone(), pair.plan.signature(&layout, params)?)
    } else {
        let Product::Code(data) = compile(p, code_bytes(&ps), widths[0], link, fixed, None)? else {
            return None;
        };
        (data, layout.params(params, mode)?)
    };
    let selection = raw::Selection::new(mode, &stages[1], flags, widths);
    if packed.is_some() && selection.is_some() {
        return None;
    }
    if projection.is_some() && selection.is_none() {
        return None;
    }
    if let Some(projected) = selection {
        projected.prepare_root(&stages[1], &mut args)?;
    }
    let (root, blob) = root_signature(device, &args, samplers, flags).ok()?;
    let mut key = blob.to_vec();
    key.extend_from_slice(places);
    let name = blobs::name("mesh triangles", &key, &[code_bytes(&ms), &data], state);
    let pixel = D3D12_SHADER_BYTECODE {
        pShaderBytecode: data.as_ptr().cast(),
        BytecodeLength: data.len(),
    };
    let pso = blobs::record_mesh("record", &name, || {
        mesh_pipeline(device, &root, ms, pixel, g, mask, depth, &name)
    })
    .inspect_err(|e| tracing::warn!(?e, "draw record PSO refused"))
    .ok()?;
    let pso_unk = Some(pso.cast().ok()?);
    let root_unk = Some(root.cast().ok()?);
    crate::host::name(&pso, || format!("draw record {}", base.name));
    let raw = selection.and_then(|selection| {
        let Product::Code(program) =
            compile(p, code_bytes(&ps), widths[0], link, false, Some(selection))?
        else {
            return None;
        };
        if program.as_ref() == data.as_ref() || !selection.current() {
            return None;
        }
        #[cfg(test)]
        if selection.pages && let Some(dir) = std::env::var_os("LARP_TEST_PAGES_DIR") {
            let stem = format!("{}.{}.{}", m.shader.hash, p.shader.hash, widths[0]);
            for (arm, bytes) in [("dynamic", data.as_ref()), ("pages", program.as_ref())] {
                let path = std::path::Path::new(&dir).join(format!("{stem}.{arm}.dxil"));
                assert!(std::fs::read(&path).unwrap() == bytes, "different shader at {path:?}");
            }
            eprintln!("page shaders matched {stem}");
        }
        let projected_ms = match &projection {
            Some((mesh, _)) => D3D12_SHADER_BYTECODE {
                pShaderBytecode: mesh.dxil.as_ptr().cast(),
                BytecodeLength: mesh.dxil.len(),
            },
            None => ms,
        };
        let label = blobs::name(
            "mesh triangles",
            &key,
            &[code_bytes(&projected_ms), &program],
            state,
        );
        let pixel = D3D12_SHADER_BYTECODE {
            pShaderBytecode: program.as_ptr().cast(),
            BytecodeLength: program.len(),
        };
        let extra = blobs::record_mesh("raw", &label, || {
            mesh_pipeline(device, &root, projected_ms, pixel, g, mask, depth, &label)
        })
        .inspect_err(|e| tracing::warn!(?e, "raw draw record PSO refused"))
        .ok()?;
        crate::host::name(&extra, || format!("raw draw record {}", base.name));
        raw::Alternate::new(selection, extra, projection.map(|(_, table)| table)).map(Box::new)
    });
    // A widened shared layout is useful only with its complete projected
    // pair. Keep any actual cache writer receipt for the preparation audit,
    // and never publish a partially constructed joint candidate to draws.
    if matches!(mode, Mode::Joint | Mode::Pages) && raw.is_none() {
        tracing::warn!(?mode, "required draw record PSO refused");
        return None;
    }
    if mode == Mode::Pages && let Some(alt) = &raw {
        let request = alt.pending();
        for &(i, _, _, bytes, _) in &stages[1].promoted_srvs {
            if request.wants(i) {
                PAGE_SIZES.add(bytes);
            }
        }
    }
    STATS[1].fetch_add(1, Relaxed);
    Some(Box::new(Pair {
        raw,
        packing: packed.map(|s| s.plan),
        widths,
        mode,
        pipeline: HostPipeline {
            view_history: Default::default(),
            batch: None,
            record: None,
            table_sibling: None,
            grade: None,
            bind_trace: BindTrace::new(name),
            compute: false,
            mesh: true,
            pso,
            root,
            pso_unk,
            root_unk,
            stages,
            name: base.name.clone(),
            slots: 0,
            inputs: Arc::from([]),
            input_ranges: [(0, 0); 32],
            rects: RectMode::None,
            state: String::new(),
            samples: base.samples,
            sample_mask: base.sample_mask,
            quad_stage: false,
            card_name: OnceLock::new(),
            group_base: None,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_cache_seeding_is_limited_to_exact_registered_maxima() {
        let sizes = PageSizes([const { AtomicU64::new(0) }; 256]);
        for n in [0, 4, 255, 256, 260, 1572, 65536, 65540, u32::MAX] {
            sizes.add(n);
        }
        for n in 0..=65540 {
            assert_eq!(sizes.bit(n).is_some_and(|(w, b)| w.load(Relaxed) & b != 0),
                       matches!(n, 4 | 256 | 260 | 1572 | 65536));
        }
    }

    #[test]
    fn explicit_selection_never_grants_fixed_addresses_to_inline_roots() {
        let hash = "fedcba9876543210";
        let pixel = "abababababababab";
        let select = |spec: &str, hash: &str| super::select(spec, hash, pixel);
        let pair = format!("biased-common:{hash}+{pixel}");
        assert_eq!(select(&pair, hash), Some(Mode::BiasedCommon));
        assert_eq!(
            select(&format!("joint:{hash}+{pixel}"), hash),
            Some(Mode::Joint)
        );
        assert_eq!(select(&format!("pages:{hash}+{pixel}"), hash), Some(Mode::Pages));
        assert_eq!(select(&format!("packed:{hash}+{pixel}"), hash), Some(Mode::Packed));
        assert_eq!(select(&format!("relative:{hash}+{pixel}"), hash), Some(Mode::Relative));
        assert_eq!(select("relative:1", hash), None);
        for bad in ["packed", "packed:1", "packed:fedcba9876543210", "packed:+abababababababab"] {
            assert_eq!(select(bad, hash), None);
        }
        for bad in ["joint", "joint:1", "joint:fedcba9876543210", "pages", "pages:1", "pages:fedcba9876543210"] {
            assert_eq!(select(bad, hash), None);
        }
        assert_eq!(super::select(&pair, hash, hash), None);
        assert_eq!(select(&format!("{pair},{hash}"), hash), None);
        assert_eq!(select(&format!("{pair},{hash}+a"), hash), None);
        assert_eq!(
            select(&format!("{pair},{pixel}+{hash}"), hash),
            Some(Mode::BiasedCommon)
        );
        for (label, mode) in [("inline", Mode::Inline), ("fixed", Mode::Fixed)] {
            assert_eq!(select(label, hash), Some(mode));
            assert_eq!(select(&format!("{label}:{hash}"), hash), Some(mode));
            assert_eq!(select(&format!("{label}:0000000000000000"), hash), None);
        }
        assert_eq!(select("1", hash), Some(Mode::Cbv));
        assert_eq!(select(hash, hash), Some(Mode::Cbv));
        for bad in ["", "0", "fixed:inline", "inline:fixed", "fixed:", "other:1"] {
            assert_eq!(select(bad, hash), None);
        }
    }

    fn block(width: u32, pixel: bool) -> D3D12_ROOT_PARAMETER1 {
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            ShaderVisibility: if pixel {
                D3D12_SHADER_VISIBILITY_PIXEL
            } else {
                D3D12_SHADER_VISIBILITY_MESH
            },
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0,
                    RegisterSpace: USER_DATA_SPACE,
                    Num32BitValues: width,
                },
            },
        }
    }

    #[test]
    fn all_ordinary_views_keep_their_relative_order_after_record_insertion() {
        for anchor in 1..=12 {
            let mut params = vec![D3D12_ROOT_PARAMETER1::default(); 17];
            for p in &mut params {
                p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
            }
            params[0] = block(12, false);
            params[anchor] = block(8, true);
            let layout = Layout::new(&params, [(0, 12), (anchor as u32, 8)]).unwrap();
            assert_eq!(layout.index(0), None);
            assert_eq!(layout.index(anchor as u32), None);
            assert_eq!(layout.index(17), None);
            let indices: Vec<_> = (0..17).filter_map(|i| layout.index(i)).collect();
            assert_eq!(indices, (1..16).collect::<Vec<_>>());
            let shared = layout.params(&params, Mode::Cbv).unwrap();
            assert_eq!(root_param_dwords(&shared), 32);
            assert_eq!(root_param_dwords(&params), 50);
            assert_eq!(shared[0].ParameterType, D3D12_ROOT_PARAMETER_TYPE_CBV);
            assert_eq!(shared[0].ShaderVisibility, D3D12_SHADER_VISIBILITY_ALL);
            let inline = layout.params(&params, Mode::Inline).unwrap();
            assert_eq!(root_param_dwords(&inline), 50);
            assert_eq!(inline[0].ShaderVisibility, D3D12_SHADER_VISIBILITY_ALL);
            assert_eq!(
                inline[0].ParameterType,
                D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS
            );
            assert_eq!(unsafe { inline[0].Anonymous.Constants.Num32BitValues }, 20);
        }
    }

    #[test]
    fn reject_unknown_visibility_wrong_b0_and_overfull_pairs() {
        let mut p = [block(8, false), block(8, true)];
        for slots in [
            [(0, 8), (0, 8)],
            [(0, 8), (2, 8)],
            [(0, 8), (1, 7)],
            [(0, 4), (1, 8)],
        ] {
            assert!(Layout::new(&p, slots).is_none());
        }
        p[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        assert!(Layout::new(&p, [(0, 8), (1, 8)]).is_none());
        p[1] = block(8, true);
        p[1].Anonymous.Constants.ShaderRegister = 1;
        assert!(Layout::new(&p, [(0, 8), (1, 8)]).is_none());
        p[1] = block(60, true);
        assert!(Layout::new(&p, [(0, 8), (1, 60)]).is_none());
    }

    #[test]
    fn two_distinct_padded_blocks_fill_exactly_their_own_bytes() {
        for n in (4..=60).step_by(4) {
            for m in (4..=64 - n).step_by(4) {
                let mut storage = [0xfefefefe_u32; 66];
                let mut packet = Write {
                    gpu: 256,
                    packing: None,
                    target: storage[1..65].as_mut_ptr().cast(),
                    widths: [n as u32, m as u32],
                    stage: 0,
                    _list: std::marker::PhantomData,
                };
                let a: Vec<u32> = (0..n as u32).map(|w| w ^ 0x01700000).collect();
                let b: Vec<u32> = (0..m as u32).map(|w| w ^ 0xff000000).collect();
                assert!(!packet.append(&a[..n - 1]));
                assert!(packet.append(&a));
                assert!(packet.append(&b));
                assert!(!packet.append(&b));
                assert_eq!(packet.finish(), Some(Publication::Cbv(256)));
                assert_eq!(storage[0], 0xfefefefe);
                assert_eq!(&storage[1..1 + n], a.as_slice());
                assert_eq!(&storage[1 + n..1 + n + m], b.as_slice());
                assert!(storage[n + m + 1..].iter().all(|w| *w == 0xfefefefe));
                let mut temp = std::mem::MaybeUninit::<[u32; 64]>::uninit();
                let mut inline = Write {
                    gpu: 0,
                    packing: None,
                    target: temp.as_mut_ptr().cast(),
                    widths: [n as u32, m as u32],
                    stage: 0,
                    _list: std::marker::PhantomData,
                };
                assert!(inline.append(&a));
                assert!(inline.append(&b));
                assert_eq!(
                    inline.finish(),
                    Some(Publication::Inline(&storage[1..1 + n + m]))
                );
            }
        }
    }
}
