//! Private fixed SRV table for the reviewed grading pixel shader. Only
//! descriptors are copied. Their resources and synchronization are exactly
//! those of the original draw. No title descriptor is made or refreshed.

use super::{DynamicSlots, HostHeap, SINGLES, ViewShadow};
use crate::descriptor::stage;
use larp_shader::emit;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, D3D12_GPU_DESCRIPTOR_HANDLE,
};
use windows::core::Interface;

// t0..22, space2 in scripts/native/fullscreen/bundle.py. Exact bytes:
// no masking off UAV, unknown, or other shape bits. Never synthesize a
// differently typed null when a source fails one of these checks.
const SHAPES: [u8; 23] = [11, 11, 11, 2, 2, 2, 7, 4, 2, 2, 1, 4, 2, 4, 2, 4, 4, 10, 2, 1, 10, 1, 2];
const COUNT: u32 = SHAPES.len() as u32;
const NULL: u32 = 999_999;
const FED: u32 = 606_783;
const STAGED_START: u32 = FED + SINGLES;

/// A private, bind-only run. Never use a published bundle as a copy source:
/// there is deliberately no second publication to its CPU shadow or t253.
#[must_use]
pub(crate) struct GradeBundle {
    heap: Arc<HostHeap>,
    first: u32,
    shifts: [u32; 3],
}

impl Drop for GradeBundle {
    fn drop(&mut self) {
        self.heap.release(self.first, COUNT);
    }
}

fn physical_heap(bound: usize, actual: usize, sampler: bool, first: u32, count: u32) -> bool {
    bound != 0 && bound == actual && !sampler && first == FED && count == SINGLES
}

/// The fixed fed view, title/null slots, tagged words and either clamp
/// sentinel are excluded. Occupancy is necessary but cannot prove single
/// publication: a batch may contain unused slots or earlier bundles.
fn occupied(slots: &DynamicSlots, index: u32, staged_here: bool) -> bool {
    if index <= FED || index >= NULL {
        return false;
    }
    if index >= STAGED_START {
        return staged_here;
    }
    let bit = (index - FED) as usize;
    slots.len == SINGLES && slots.words[bit / 64] & (1u64 << (bit % 64)) != 0
}

fn checked_sources(
    slots: &[u32; 23],
    mut metadata: impl FnMut(u32) -> Option<(u8, u8)>,
) -> Result<[u32; 3], &'static str> {
    let mut shifts = [0; 3];
    for (i, &slot) in slots.iter().enumerate() {
        let (shape, shift) = metadata(slot).ok_or("unavailable grading descriptor")?;
        if shape != super::buffer_shape(SHAPES[i], true) {
            return Err("grading SRV shape");
        }
        if i < 3 && matches!(shift, 0 | 4 | 8 | 12) {
            shifts[i] = u32::from(shift);
        } else if shift != 0 {
            return Err("grading SRV shift");
        }
    }
    Ok(shifts)
}

fn disjoint(first: u32, slots: &[u32; 23]) -> bool {
    first > FED && first.checked_add(COUNT).is_some_and(|end| {
        end <= STAGED_START && slots.iter().all(|s| !(first..end).contains(s))
    })
}

impl GradeBundle {
    /// Copy all 23 views in order, preserving repeated source slots.
    ///
    /// # Safety
    /// The caller must prove that each unmodified slot is the exact original
    /// draw's initialized single or staged view, published from this heap's
    /// CPU shadow and immutable while copying. A shape or an allocation bit
    /// cannot establish this. Keep the original backing resources, access
    /// protections and this lease through every execution of the recording.
    /// Do not bind the result to any other shader or in a different heap.
    pub(crate) unsafe fn publish(
        heap: Arc<HostHeap>,
        bound: usize,
        slots: [u32; 23],
    ) -> Result<Self, &'static str> {
        let shifts = Self::inspect(&heap, bound, &slots)?;
        let shadow = heap.shadow.as_ref().ok_or("missing grading descriptor shadow")?;
        let mut src = [D3D12_CPU_DESCRIPTOR_HANDLE::default(); 23];
        for (handle, &slot) in src.iter_mut().zip(&slots) {
            *handle = shadow.get(slot).ok_or("grading descriptor outside shadow")?;
        }
        // SAFETY: src comes from this exact shadow under the caller's
        // publication and liveness contract.
        unsafe { Self::copy(heap, slots, src, shifts) }
    }

    pub(crate) fn inspect(
        heap: &HostHeap, bound: usize, slots: &[u32; 23],
    ) -> Result<[u32; 3], &'static str> {
        let actual = heap.heap.as_raw() as usize;
        if cfg!(feature = "diagnostics")
            || !physical_heap(bound, actual, heap.sampler, heap.dynamic_base, heap.dynamic)
            || FED + ViewShadow::LEN != NULL
            || emit::view_heap_limit() != NULL
            || emit::heap_view_slot() != FED
            || heap.gpu == 0 || heap.cpu == 0 || heap.step == 0
        {
            return Err("grading descriptor heap");
        }
        let shadow = heap.shadow.as_ref().ok_or("missing grading descriptor shadow")?;
        if shadow.first != FED || shadow.step != heap.step as usize || shadow.cpu == 0
            || shadow._heap.as_raw() == heap.heap.as_raw()
        {
            return Err("grading descriptor shadow");
        }
        let (gpu, table) = heap.shifts.as_ref().ok_or("missing grading descriptor metadata")?;
        if *gpu == 0 || table.card.is_null() {
            return Err("grading shift table");
        }
        let staged_here = stage::region_in(&heap.heap);
        let shifts = {
            let allocated = heap.next.lock().map_err(|_| "grading descriptor allocator")?;
            checked_sources(slots, |slot| {
                if !occupied(&allocated, slot, staged_here) {
                    return None;
                }
                let i = slot as usize;
                Some((table.shape.get(i)?.load(Ordering::Relaxed), table.held.get(i)?.load(Ordering::Relaxed)))
            })?
        };
        Ok(shifts)
    }

    unsafe fn copy(
        heap: Arc<HostHeap>, slots: [u32; 23],
        src: [D3D12_CPU_DESCRIPTOR_HANDLE; 23], shifts: [u32; 3],
    ) -> Result<Self, &'static str> {
        let host = crate::host::host().ok_or("grading descriptor device")?;
        let first = heap.dynamic(COUNT).ok_or("no grading descriptor run")?;
        // Take ownership before any further failure is possible. Drop also
        // unwinds a later refusal before the private draw is recorded.
        let lease = Self { heap, first, shifts };
        if !disjoint(first, &slots) {
            return Err("overlapping grading descriptor run");
        }
        let dst = lease.heap.cpu(lease.first());
        let sizes = [1u32; 23];
        // SAFETY: one fresh, disjoint dynamic run. Source ownership is
        // required by the caller contract and every handle was obtained
        // from the CPU-only ViewShadow kept alive by the lease's heap.
        // A single destination range consumes the 23 sources in order.
        unsafe {
            host.device.CopyDescriptors(
                1, &dst, Some(&COUNT), COUNT, src.as_ptr(), Some(sizes.as_ptr()),
                D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            );
        }
        Ok(lease)
    }

    pub(crate) fn gpu(&self) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        self.heap.gpu_handle(self.first)
    }

    pub(crate) fn shifts(&self) -> [u32; 3] {
        self.shifts
    }

    pub(crate) fn first(&self) -> u32 {
        self.first
    }
}

#[cfg(test)]
impl HostHeap {
    /// # Safety
    /// For the offscreen test only. The caller exclusively owns this fresh
    /// single and retains the matching resource through the final fence.
    pub(crate) unsafe fn grade_test_srv(
        &self,
        slot: u32,
        resource: &windows::Win32::Graphics::Direct3D12::ID3D12Resource,
        desc: &windows::Win32::Graphics::Direct3D12::D3D12_SHADER_RESOURCE_VIEW_DESC,
        shift: u32,
    ) {
        assert!(slot < STAGED_START && occupied(&self.next.lock().unwrap(), slot, false));
        let shape = super::srv_desc_shape(Some(desc), Some(resource));
        assert!(shape != 0 && (shift == 0 || (shape == 11 && matches!(shift, 4 | 8 | 12))));
        let dst = self.shadow.as_ref().unwrap().get(slot).unwrap();
        let device = &crate::host::host().unwrap().device;
        if matches!(shape, 10 | 11) {
            let element = if shape == 11 { 4 } else { 16 };
            assert!(crate::byteviews::srv(device, resource, desc, element, dst), "unconfirmed buffer SRV");
        } else {
            // SAFETY: private, initialized resource and fresh slot as above.
            unsafe { device.CreateShaderResourceView(resource, Some(desc), dst) };
        }
        self.publish_slot(slot);
        self.set_shift(slot, shift);
        self.set_slot_shape(slot, super::buffer_shape(shape, true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{buffer_shape, public_shape};

    #[test]
    fn a_buffer_needs_positive_creation_evidence_even_after_slot_reuse() {
        let slots = std::array::from_fn(|i| FED + 1 + i as u32);
        for (i, expected) in SHAPES.into_iter().enumerate() {
            let made = buffer_shape(expected, true);
            assert_eq!(public_shape(made), expected);
            assert_eq!(public_shape(buffer_shape(expected, false)), expected);
            let result = checked_sources(&slots, |s| {
                let lane = (s - FED - 1) as usize;
                Some((buffer_shape(SHAPES[lane], i != lane), 0))
            });
            assert_eq!(result.is_err(), matches!(expected, 10 | 11));
        }
        for shape in [0, 1, 2, 4, 5, 6, 7, 10, 11] {
            for flags in [0, 0x40, 0x80, 0xc0] {
                assert_eq!(public_shape(buffer_shape(shape | flags, true)), shape | flags);
            }
        }
    }

    #[test]
    fn exact_heap_and_occupied_publication_regions_only() {
        assert!(physical_heap(41, 41, false, FED, SINGLES));
        assert!(!physical_heap(0, 0, false, FED, SINGLES));
        assert!(!physical_heap(41, 42, false, FED, SINGLES));
        assert!(!physical_heap(41, 41, true, FED, SINGLES));
        assert!(!physical_heap(41, 41, false, FED + 1, SINGLES));
        assert!(!physical_heap(41, 41, false, FED, SINGLES - 1));
        let mut allocator = DynamicSlots::new(SINGLES, 1);
        assert_eq!(allocator.take(65), Some(1));
        for slot in [FED + 1, FED + 63, FED + 64, FED + 65] {
            assert!(occupied(&allocator, slot, false));
        }
        for slot in [0, FED - 1, FED, FED + 66, STAGED_START - 1, NULL, NULL + 1, u32::MAX] {
            assert!(!occupied(&allocator, slot, true));
        }
        for slot in [STAGED_START, NULL - 1] {
            assert!(!occupied(&allocator, slot, false));
            assert!(occupied(&allocator, slot, true));
        }
        assert_eq!(allocator.clear_range_count(1, 66), 65);
        assert!(!occupied(&allocator, FED + 1, true));
    }

    #[test]
    fn exact_shapes_shifts_and_shadow_metadata_on_every_lane() {
        let slots = std::array::from_fn(|i| FED + 1 + i as u32);
        for a in [0, 4, 8, 12] {
            for b in [0, 4, 8, 12] {
                for c in [0, 4, 8, 12] {
                    let raw = [a, b, c];
                    let shifts = checked_sources(&slots, |s| {
                        let lane = (s - FED - 1) as usize;
                        Some((buffer_shape(SHAPES[lane], true), raw.get(lane).copied().unwrap_or(0)))
                    });
                    assert_eq!(shifts, Ok(raw.map(u32::from)));
                }
            }
        }
        for (lane, &slot) in slots.iter().enumerate() {
            let kind = buffer_shape(SHAPES[lane], true);
            let invalid = [None, Some((0, 0)), Some((kind | 0x40, 0)), Some((kind, 1)),
                Some((kind, 16)), Some((kind, if lane < 3 { 255 } else { 4 }))];
            for bad in invalid {
                let result = checked_sources(&slots, |s| {
                    if s == slot { bad } else { Some((buffer_shape(SHAPES[(s - FED - 1) as usize], true), 0)) }
                });
                assert!(result.is_err(), "lane {lane}, {bad:?}");
            }
        }
    }

    #[test]
    fn repeated_sources_preserve_order_and_run_is_always_private() {
        let mut slots = std::array::from_fn(|i| STAGED_START + i as u32);
        slots[1] = slots[0];
        slots[5] = slots[3];
        let got = checked_sources(&slots, |s| {
            Some((buffer_shape(SHAPES[(s - STAGED_START) as usize], true), if s == STAGED_START { 8 } else { 0 }))
        });
        assert_eq!(got, Ok([8, 8, 0]));
        assert!(disjoint(FED + 1, &slots));
        assert!(disjoint(STAGED_START - COUNT, &slots));
        for first in [0, FED, STAGED_START - COUNT + 1, STAGED_START, NULL, u32::MAX] {
            assert!(!disjoint(first, &slots));
        }
        let first = FED + 100;
        for slot in first..first + COUNT {
            slots[22] = slot;
            assert!(!disjoint(first, &slots));
        }
        slots[22] = first + COUNT;
        assert!(disjoint(first, &slots));
    }
}
