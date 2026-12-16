//! Exact VS reads for the private offset strip. No title memory or upload
//! mapping is read here. Bytes come from the draw's recording or a proven
//! unchanged texel at its submission boundary. Do not interpret a cache
//! hit as a resource or an allocation.

use super::{
    CONSTANT_BYTES, ConstantSource, HEAP_NULL, INDEXED_DIGEST, POSITION_BYTES, Plan, Roots,
    Slot, TABLE_DIGEST, epoch, physical, slot_path,
};
use crate::barriers::{self, Wait};
use crate::descriptor::{self, host::physical as ledger, stage};
use crate::draw::fullscreen_capture::{Copy as Readback, payloads::Slab, readback, textures};
use crate::draw::State;
use crate::host::HostList;
use crate::object::This;
use crate::pipeline::host::SrvTarget;
use crate::shadow::Shadow;
use std::{fmt::Write as _, io, path::Path, sync::Arc};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

const IA_BYTES: u64 = POSITION_BYTES * 3;

/// Tie the publication to the original VS setter, before the pixel stage
/// or IA setup, and compare it again at every witness check.
pub(super) fn publication(state: &State, roots: Roots, view_heap: usize) -> Option<u64> {
    if !ledger::enabled() || state.heaps[0] == 0 {
        return None;
    }
    let heap = descriptor::heap(state.heaps[0] as This).published_owner()?;
    if heap.heap.as_raw() as usize != view_heap {
        return None;
    }
    let first = heap.gpu_handle(0).ptr;
    let step = heap.gpu_handle(1).ptr.checked_sub(first)?;
    let binding = physical(&state.sent.args[0], roots, first, step)?;
    Some(heap.physical_srv(binding.texture_slot)?.generation)
}

struct Buffer {
    resource: ID3D12Resource,
    base: u64,
    width: u64,
    flags: u32,
    heap: u32,
    slab: Option<Slab>,
}

fn readable(d: D3D12_RESOURCE_DESC, heap: D3D12_HEAP_TYPE) -> bool {
    d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER
        && d.Width != 0 && d.Height == 1 && d.DepthOrArraySize == 1 && d.MipLevels == 1
        && d.Format.0 == 0 && d.SampleDesc.Count == 1 && d.SampleDesc.Quality == 0
        && d.Layout == D3D12_TEXTURE_LAYOUT_ROW_MAJOR
        && matches!(heap, D3D12_HEAP_TYPE_DEFAULT | D3D12_HEAP_TYPE_UPLOAD | D3D12_HEAP_TYPE_GPU_UPLOAD)
}

impl Buffer {
    fn new(resource: &ID3D12Resource, source: Option<&Shadow>) -> Option<Self> {
        let slab = match source {
            Some(s) if s.buffer.as_raw() == resource.as_raw() => Slab::of(s).ok()?,
            Some(_) => return None,
            None => None,
        };
        let mut heap = D3D12_HEAP_PROPERTIES::default();
        // SAFETY: caller retains a Shadow or the recorded list allocation.
        let (desc, base) = unsafe {
            resource.GetHeapProperties(Some(&mut heap), None).ok()?;
            (resource.GetDesc(), resource.GetGPUVirtualAddress())
        };
        // Only Slab::of on this exact Shadow can authorize an append-only
        // placed allocation, including a WRITE_BACK/L0 custom heap. There
        // is no such witness for list scratch or generic custom heaps.
        if base == 0 || (slab.is_none()
            && (!readable(desc, heap.Type) || !crate::poolheap::outside_pool(resource)))
        {
            return None;
        }
        base.checked_add(desc.Width)?;
        Some(Self {
            resource: resource.clone(), base, width: desc.Width,
            flags: desc.Flags.0 as u32, heap: heap.Type.0 as u32, slab,
        })
    }

    fn shadow(source: &Shadow) -> Option<Self> {
        // Exclude piece windows and any special CPU readback path.
        if source.pieces_buffer() || source.readback().is_some() {
            return None;
        }
        let b = Self::new(&source.buffer, Some(source))?;
        let (start, len) = source.span();
        start.checked_add(len)?;
        (b.base == source.gpu(start) && len <= b.width).then_some(b)
    }
}

struct Constant {
    buffer: Buffer,
    offset: u64,
    path: &'static str,
    hold: Option<Arc<Shadow>>,
}

/// A copied list allocation is a particular subrange, not the entire
/// surrounding scratch chunk. Neither the allocator nor deferred fills
/// are invoked by this diagnostic.
fn upload_offset(
    block: (u64, u64), allocation: (u64, u64), record: (u64, u32),
    backing: (u64, u64), root: u64,
) -> Option<u64> {
    let (start, len) = block;
    let (offset, gpu) = allocation;
    let (address, size) = record;
    let (base, width) = backing;
    let delta = address.checked_sub(start)?;
    if address.checked_add(u64::from(size))? > start.checked_add(len)?
        || offset.checked_add(len)? > width
        || base.checked_add(offset)? != gpu
        || gpu.checked_add(delta)? != root
    {
        return None;
    }
    super::constant_offset(root, base, width, offset.checked_add(delta)?, u64::from(size))
}

/// Mirror Memo's read-only range and exact-hit predicates, without a
/// title lookup, cache warming or a refresh. Multiple hits must agree.
fn memo<'a>(plan: &'a Plan<'_>) -> Option<&'a Arc<Shadow>> {
    let m = &plan.state.memo;
    if m.seq != plan.epoch.descriptors || m.frame != plan.epoch.frame {
        return None;
    }
    let (address, size) = plan.cbv_record;
    let size = u64::from(size);
    let end = address.checked_add(size)?;
    let mut found = None;
    for (&(from, until, limit), slot) in m.range_bounds.get(..m.range_count)?.iter()
        .zip(m.range_shadows.get(..m.range_count)?)
    {
        if from <= address && address < until && end <= limit {
            let shadow = slot.as_ref()?;
            if found.is_some_and(|s| !Arc::ptr_eq(s, shadow)) {
                return None;
            }
            found = Some(shadow);
        }
    }
    for (at, len, shadow) in m.slots.iter().flatten() {
        if (*at, *len) == (address, size) {
            if found.is_some_and(|s| !Arc::ptr_eq(s, shadow)) {
                return None;
            }
            found = Some(shadow);
        }
    }
    found
}

fn constant(plan: &Plan<'_>, list: &HostList) -> Option<Constant> {
    let (address, size) = plan.cbv_record;
    let size = u64::from(size);
    let (shadow, path) = match plan.cbv_source {
        ConstantSource::Fed { offset } => {
            let fed = crate::heapfeed::copy_holding(address, size)?;
            if !fed.fed() || fed.offset_in(address)? != offset
                || plan.state.fed_held != (list.id(), Arc::as_ptr(fed) as usize)
            {
                return None;
            }
            (fed, "fed")
        }
        ConstantSource::CachedAddress => {
            if plan.state.cbv_gpu_cache.get(&plan.cbv_record).copied()? != plan.cbv_gpu {
                return None;
            }
            let mut allocations = plan.state.upload_blocks.blocks.iter().filter(|b| {
                address.checked_sub(b.start).is_some_and(|into| into < b.len)
            });
            if let Some(b) = allocations.next() {
                let (resource, offset, gpu) = b.copy.as_ref()?;
                if allocations.next().is_some()
                    || list.capture_scratch(resource.as_raw() as usize)?.as_raw() != resource.as_raw()
                {
                    return None;
                }
                let buffer = Buffer::new(resource, None)?;
                let offset = upload_offset(
                    (b.start, b.len), (*offset, *gpu), plan.cbv_record,
                    (buffer.base, buffer.width), plan.cbv_gpu,
                )?;
                return Some(Constant { buffer, offset, path: "upload_block", hold: None });
            }
            // Unattributed scratch and card_constants slabs do not have
            // a suballocation proof. Do not search all VAs for a hit.
            (memo(plan)?, "shadow")
        }
        ConstantSource::Unknown => return None,
    };
    let buffer = Buffer::shadow(shadow)?;
    let offset = shadow.offset_in(address)?;
    if offset.checked_add(size)? > shadow.span().1
        || shadow.room(address) < size.next_multiple_of(256)
    {
        return None;
    }
    let offset = super::constant_offset(plan.cbv_gpu, buffer.base, buffer.width, offset, size)?;
    Some(Constant { buffer, offset, path, hold: Some(shadow.clone()) })
}

fn texel_size(view: [u32; 10]) -> Option<usize> {
    let [format, dimension, mapping, 0, 0, levels, 0, 0, 0, 0] = view else { return None };
    // No array, plane, mip offset, LOD floor or typeless interpretation.
    // Keep the full texel including unused channels and require the
    // default component mapping, as checked again in textures::texel.
    if dimension != D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32
        || !matches!(levels, 1 | u32::MAX)
        || mapping != D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING
        || !matches!(format, 2 | 6 | 10 | 11 | 13 | 16 | 24 | 26 | 28 | 29 | 31 | 34 | 35
            | 37 | 49 | 51 | 67 | 87 | 88 | 91 | 93)
    {
        return None;
    }
    let (n, 1) = crate::resource::element(format)? else { return None };
    usize::try_from(n).ok()
}

fn source(plan: &Plan<'_>, heap: &descriptor::host::HostHeap) -> Option<ledger::Published> {
    let state = plan.state;
    let bound = state.grade_vertex.as_ref()?.sealed()?;
    let slot = plan.texture_slot;
    if state.tables_gone || slot >= HEAP_NULL || heap.heap.as_raw() as usize != bound.view_heap
        || slot_path(state, heap, &plan.texture_record, slot)? != plan.slot_path
    {
        return None;
    }
    let p = heap.physical_srv(slot)?;
    if p.generation == 0 || bound.publication? != p.generation || p.shift != 0
        || matches!(&p.owner, ledger::Lease::Buffer(_))
    {
        return None;
    }
    if plan.slot_path == Slot::Single {
        let id = p.owner.resource()?.as_raw();
        let e = plan.epoch;
        if state.table_srv_cache_key
            != (e.list, e.refresh, e.descriptors, state.seen.objects_emptied, stage::moved())
            || !state.held.iter().any(|h| h.0.as_raw() == id)
            || [&state.singles, &state.bundle_slots].iter().any(|s| {
                s.heap == state.heaps[0] && s.remaining.contains(&slot)
            })
        {
            return None;
        }
    }
    Some(p)
}

fn destination(n: u64) -> Option<Readback> {
    let row = usize::try_from(n).ok()?;
    Some(Readback { buffer: readback(n)?, row, pitch: row, rows: 1 })
}

pub(in crate::draw::fullscreen_capture) struct Payload {
    report: String,
    positions: Readback,
    constants: Readback,
    texel: Readback,
}

impl Plan<'_> {
    /// Call after note_gpu_work flushed the original barriers, before any
    /// other copies. The two global waits themselves invalidate the caches.
    pub(in crate::draw::fullscreen_capture) fn capture(
        &self, list: &HostList, prelude: &mut textures::Prelude,
    ) -> Result<Payload, &'static str> {
        let state = self.state;
        let epoch_ok = || {
            !list.compute && !list.queries().open()
                && state.targets_noted == Some((list.uses_key(), 0))
                && epoch(state, list, self.pipeline) == Ok(self.epoch)
        };
        if !ledger::enabled() || !epoch_ok() {
            return Err("VS physical recording");
        }
        let ia = Buffer::shadow(self.ia).ok_or("VS IA buffer provenance")?;
        let base = self.ia.offset_in(self.view.address).ok_or("VS IA base")?;
        if super::positions(self.view, base, ia.width) != Some(self.positions)
            || ia.slab.is_some_and(|s| self.positions.iter().any(|&at| !s.covers(at, POSITION_BYTES)))
        {
            return Err("VS IA extent");
        }
        let cb = constant(self, list).ok_or("VS b128 allocation unavailable")?;
        let heap = descriptor::heap(state.heaps[0] as This).published_owner().ok_or("VS heap")?;
        let p = source(self, &heap).ok_or("VS unverified physical texture")?;
        let texture = p.owner.resource().ok_or("VS texture owner")?;
        let [key] = state.targets.as_slice() else { return Err("VS target count") };
        let target = crate::resource::host_copy_made(*key as This).ok_or("VS target")?;
        if texture.as_raw() == target.texture.as_raw()
            || texture.as_raw() == ia.resource.as_raw()
            || texture.as_raw() == cb.buffer.resource.as_raw()
            || (!crate::poolheap::outside_pool(&target.texture) && !crate::poolheap::outside_pool(texture))
        {
            return Err("VS possible texture alias");
        }
        let bytes = texel_size(p.view).ok_or("VS unsupported texture view")?;
        // SAFETY: the ledger's upgraded lease keeps the physical SRV live.
        let d = unsafe { texture.GetDesc() };
        let texel = textures::texel(list, &p)?;
        if texel.bytes() < bytes as u64 || texel.bytes() > 512 {
            return Err("VS unexpected texel footprint");
        }
        let positions = destination(IA_BYTES).ok_or("VS IA readback")?;
        let constants = destination(CONSTANT_BYTES).ok_or("VS b128 readback")?;

        // Local resource IDs are scoped to these three VS inputs. No
        // process pointer or absolute address enters the output.
        let cb_id = u32::from(ia.resource.as_raw() != cb.buffer.resource.as_raw());
        let spec = [
            u64::from(self.texture_slot), p.generation, 2, u64::from(p.shift),
            d.Dimension.0 as u64, d.Width, u64::from(d.Height), u64::from(d.DepthOrArraySize),
            u64::from(d.MipLevels), d.Format.0 as u64, u64::from(d.SampleDesc.Count),
            u64::from(d.SampleDesc.Quality), d.Layout.0 as u64, d.Flags.0 as u64,
        ];
        let (mode, digest) = match self.roots.texture {
            SrvTarget::Table(_) => ("table", TABLE_DIGEST),
            SrvTarget::Word(2) => ("indexed", INDEXED_DIGEST),
            _ => return Err("VS addressing"),
        };
        let mut report = format!(
            "vs_program_blake3={digest}\nvs_addressing={mode}\n\
             vs_physical_srv={spec:?}\nvs_physical_view={:?}\n\
             vs_ia_resource=[0, {}, {}, {}]\n\
             vs_cbv_resource=[{cb_id}, {}, {}, {}, {}, {CONSTANT_BYTES}]\nvs_cbv_path={}\n",
            p.view, ia.width, ia.flags, ia.heap, cb.buffer.width, cb.buffer.flags, cb.buffer.heap,
            cb.offset, cb.path,
        );
        if let Some(slab) = ia.slab {
            writeln!(report, "vs_slab[ia]={:?}", slab.describe(0)).map_err(|_| "VS IA slab inventory")?;
        }
        if let Some(slab) = cb.buffer.slab {
            // constant() also checks the complete record against the
            // Shadow's logical span, not merely the 48 consumed bytes.
            if cb.path != "shadow" || !slab.covers(cb.offset, u64::from(self.cbv_record.1)) {
                return Err("VS b128 slab extent");
            }
            writeln!(report, "vs_slab[b128]={:?}", slab.describe(cb_id as usize))
                .map_err(|_| "VS b128 slab inventory")?;
        }
        if source(self, &heap).is_none_or(|q| q.generation != p.generation)
            || !epoch_ok()
        {
            return Err("VS changed during physical planning");
        }

        // Reserve all holds before the first command, even if another
        // diagnostic later fails. No original resource changes layout.
        list.keep(&positions.buffer);
        list.keep(&constants.buffer);
        list.keep(&ia.resource);
        list.keep(&cb.buffer.resource);
        list.hold(Box::new((Arc::clone(self.ia), cb.hold, p)));
        barriers::wait(list, Wait::CopyBefore);
        // SAFETY: all source ranges belong to the actual bound resources
        // and are valid for COPY_SOURCE. Destinations are fresh COPY_DEST
        // readbacks. Copy each POSITION separately, omitting all padding.
        unsafe {
            for (i, offset) in self.positions.into_iter().enumerate() {
                list.list.CopyBufferRegion(
                    &positions.buffer, (i as u64) * POSITION_BYTES, &ia.resource, offset, POSITION_BYTES,
                );
            }
            list.list.CopyBufferRegion(&constants.buffer, 0, &cb.buffer.resource, cb.offset, CONSTANT_BYTES);
        }
        let mut result = texel.record(list, prelude);
        barriers::wait(list, Wait::CopyAfter);
        if result.len() != 1 || result[0].row != bytes || result[0].rows != 1 {
            return Err("VS texel copy incomplete");
        }
        let texel = result.pop().ok_or("VS texel missing")?;
        Ok(Payload { report, positions, constants, texel })
    }
}

impl Payload {
    /// Called only by the single-submission, post-fence save path.
    pub(in crate::draw::fullscreen_capture) fn save(
        self, dir: &Path, report: &mut String,
    ) -> io::Result<()> {
        report.push_str(&self.report);
        for (name, image) in [
            ("positions", self.positions), ("b128", self.constants), ("texel", self.texel),
        ] {
            let file = std::fs::File::create_new(dir.join(format!("vs_{name}.bin")))?;
            let (row, rows) = (image.row, image.rows);
            let digest = image.write(file)?;
            writeln!(report, "vs_file[{name}]={row},{rows},{digest}").map_err(io::Error::other)?;
        }
        report.push_str("physical_vs=bindings_and_payloads_v1\n");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_list_block_address_and_all_three_rows_are_required() {
        let check = |len, size, width, gpu, root| upload_offset(
            (0x9000, len), (0x100, gpu), (0x9100, size), (0x1000, width), root,
        );
        assert_eq!(check(304, 48, 560, 0x1100, 0x1200), Some(512));
        assert_eq!(check(303, 48, 4096, 0x1100, 0x1200), None);
        assert_eq!(check(304, 49, 4096, 0x1100, 0x1200), None);
        assert_eq!(check(304, 47, 4096, 0x1100, 0x1200), None);
        assert_eq!(check(304, 48, 559, 0x1100, 0x1200), None);
        assert_eq!(check(304, 48, 4096, 0x1200, 0x1300), None);
        assert_eq!(check(304, 48, 4096, 0x1100, 0x1100), None);
        assert_eq!(check(u64::MAX, 48, u64::MAX, 0x1100, 0x1200), None);
        assert_eq!(check(304, 48, 4096, u64::MAX, 0x1200), None);
    }

    #[test]
    fn only_complete_uncompressed_float_compatible_texels() {
        let d = [16, 4, 5768, 0, 0, 1, 0, 0, 0, 0];
        assert_eq!(texel_size(d), Some(8));
        for (field, unsupported) in [
            (0, 1), (0, 17), (0, 18), (0, 41), (0, 71), (1, 5),
            (2, 0), (2, 4096 | 6), (2, 5768 ^ 1), (2, 5768 | (1 << 13)), (3, 1), (4, 1),
            (5, 0), (5, 2), (6, 1), (7, 1), (8, 1), (9, 1),
        ] {
            let mut invalid = d;
            invalid[field] = unsupported;
            assert_eq!(texel_size(invalid), None);
        }
        for (format, bytes) in [(2, 16), (10, 8), (16, 8), (28, 4), (34, 4), (49, 2)] {
            let mut valid = d;
            valid[0] = format;
            valid[5] = u32::MAX;
            assert_eq!(texel_size(valid), Some(bytes));
        }
    }

    #[test]
    fn buffer_refuses_readback_non_buffers_and_unknown_heap_types() {
        let desc = crate::poolheap::buffer_desc(256);
        for ty in [D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_UPLOAD, D3D12_HEAP_TYPE_GPU_UPLOAD] {
            assert!(readable(desc, ty));
        }
        for ty in [D3D12_HEAP_TYPE_READBACK, D3D12_HEAP_TYPE_CUSTOM, D3D12_HEAP_TYPE(77)] {
            assert!(!readable(desc, ty));
        }
        assert!(!readable(D3D12_RESOURCE_DESC { Width: 0, ..desc }, D3D12_HEAP_TYPE_DEFAULT));
        assert!(!readable(D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, ..desc
        }, D3D12_HEAP_TYPE_DEFAULT));
        assert!(!readable(D3D12_RESOURCE_DESC {
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN, ..desc
        }, D3D12_HEAP_TYPE_DEFAULT));
    }
}
