//! Reuse only the immutable raw view already installed by HostHeap::heap_view.
//! An optional bind never creates the view, reserves a slot or changes the
//! ordinary table path. The copy's contents still follow the normal ordered
//! uploads and GPU writes. Only the descriptor itself is stable.

use super::HostHeap;
use crate::shadow::Shadow;
use larp_shader::emit;
use std::sync::{Arc, atomic::Ordering};
use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE;
use windows::core::Interface;

impl HostHeap {
    /// Byte offset of the aligned, direct promoted root SRV in the fixed
    /// raw descriptor (`emit::heap_view_slot()`). Keep the ordinary packed
    /// bias on each shader read. None means retain the ordinary binding.
    ///
    /// The caller must supply the actual currently bound heap kept by this
    /// list, the copy and carried (address, view_len) from one resolution,
    /// and the proven upper end of all fixed dword loads (at least 16).
    /// Keep the original ownership, refresh and ordering effects, including
    /// hold_fed_once. Never apply to a bounded table SRV or a padded copy.
    #[inline]
    pub(crate) fn fed_raw_offset(
        &self,
        copy: &Arc<Shadow>,
        address: u64,
        view_len: u32,
        need: u64,
    ) -> Option<u32> {
        // Only the successful first creation of this heap's fixed slot
        // publishes its resource, after both range words and the CPU -> GPU
        // descriptor copy. Neither dynamic allocation nor stage recycling
        // can take that slot. A race with first publication can only miss.
        let resource = self.fed_raw_owner.load(Ordering::Acquire);
        if resource == 0
            || self.sampler
            || self.dynamic == 0
            || self.dynamic_base >= emit::view_heap_limit()
            || !copy.fed()
            || !Arc::ptr_eq(
                copy,
                crate::heapfeed::copy_holding(address, u64::from(view_len))?,
            )
        {
            return None;
        }
        let view = Published {
            resource,
            slot: self.dynamic_base,
            shape: self.slot_shape(self.dynamic_base),
            shift: self.slot_shift(self.dynamic_base),
            start: self.heap_view.0[0].load(Ordering::Relaxed),
            end: self.heap_view.0[1].load(Ordering::Relaxed),
        };
        let (start, len) = copy.span();
        let (width, flags) = copy.host_shape();
        if flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE) {
            return None;
        }
        let backing = Backing {
            resource: copy.buffer.as_raw() as usize,
            start,
            len,
            width,
            gpu: copy.gpu(start),
        };
        view.offset(emit::heap_view_slot(), backing, address, view_len, need)
    }
}

#[derive(Clone, Copy)]
struct Published {
    resource: usize,
    slot: u32,
    shape: u8,
    shift: u8,
    start: u64,
    end: u64,
}

#[derive(Clone, Copy)]
struct Backing {
    resource: usize,
    start: u64,
    len: u64,
    width: u64,
    gpu: u64,
}

impl Published {
    #[inline]
    fn offset(
        self,
        slot: u32,
        copy: Backing,
        address: u64,
        view_len: u32,
        need: u64,
    ) -> Option<u32> {
        if self.resource == 0
            || self.resource != copy.resource
            || self.slot != slot
            || self.shape != 11
            || self.shift != 0
            || self.start != copy.start
            || copy.gpu == 0
            || !copy.gpu.is_multiple_of(16)
            || crate::shadow::in_null_page(address)
            || !address.is_multiple_of(4)
            || !(16..=0x1_0000).contains(&need)
            || !need.is_multiple_of(4)
            || need > u64::from(view_len)
        {
            return None;
        }
        let end = copy.start.checked_add(copy.len)?;
        let bytes = copy.len.min(emit::CONSTANTS_REACH);
        if address.checked_add(u64::from(view_len))? > end
            || self.end != copy.start.checked_add(bytes)?
            || bytes > copy.width
        {
            return None;
        }
        // raw_at starts at element zero and rounds the view down to full
        // dwords. A nonempty accepted interval is at least four dwords.
        let offset = address.checked_sub(copy.start)?;
        let last = offset.checked_add(need)?;
        if !offset.is_multiple_of(4) || last > (bytes & !3) {
            return None;
        }
        copy.gpu.checked_add(last)?;
        // The first byte of the actual load is offset + the instruction's
        // constant. The original packed bias already adds offset & 15.
        u32::try_from(offset & !15).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOT: u32 = 177;
    const BASE: u64 = 0x1_2000_0000;
    const COPY: Backing = Backing {
        resource: 71,
        start: BASE,
        len: 0x10_0000,
        width: 0x10_0000,
        gpu: 0x9_0000_0000,
    };
    const VIEW: Published = Published {
        resource: COPY.resource,
        slot: SLOT,
        shape: 11,
        shift: 0,
        start: BASE,
        end: BASE + COPY.len,
    };

    #[test]
    fn root_and_heap_access_each_same_byte_including_every_bias() {
        for need in [16, 20, 128, 0xfffc, 0x1_0000] {
            for aligned in [0, 16, 0x3_fff0, 0xd_0000] {
                for bias in [0, 4, 8, 12] {
                    let at = BASE + aligned + bias;
                    let offset = VIEW.offset(SLOT, COPY, at, need as u32, need).unwrap();
                    assert_eq!(u64::from(offset), aligned);
                    let root = COPY.gpu + (at - BASE) - bias;
                    for word in (0..need).step_by(4) {
                        let actual = COPY.gpu + u64::from(offset) + (bias + word);
                        assert_eq!(actual, root + bias + word);
                    }
                }
            }
        }
    }

    #[test]
    fn unconfirmed_different_or_retyped_slot_is_never_accepted() {
        for view in [
            Published {
                resource: 0,
                ..VIEW
            },
            Published {
                resource: 72,
                ..VIEW
            },
            Published {
                slot: SLOT + 1,
                ..VIEW
            },
            Published { shape: 10, ..VIEW },
            Published { shape: 0, ..VIEW },
            Published { shift: 4, ..VIEW },
            Published {
                start: BASE + 16,
                ..VIEW
            },
            Published {
                end: VIEW.end - 4,
                ..VIEW
            },
            Published {
                end: VIEW.end + 4,
                ..VIEW
            },
        ] {
            assert_eq!(view.offset(SLOT, COPY, BASE + 64, 32, 16), None);
        }
    }

    #[test]
    fn carried_length_shadow_extent_and_real_descriptor_bound_are_independent() {
        for (at, len, need) in [
            (BASE - 4, 16, 16),
            (BASE + 2, 16, 16),
            (BASE + 4, 15, 16),
            (BASE + 12, 19, 20),
            (VIEW.end - 16, 17, 16),
            (VIEW.end - 12, 16, 16),
            (BASE, 64, 0),
            (BASE, 64, 12),
            (BASE, 64, 17),
            (BASE, 0x1_0004, 0x1_0004),
            (u64::MAX - 15, 16, 16),
        ] {
            assert_eq!(VIEW.offset(SLOT, COPY, at, len, need), None);
        }
        let copy = Backing {
            width: COPY.width - 4,
            ..COPY
        };
        assert_eq!(VIEW.offset(SLOT, copy, BASE, 16, 16), None);
        // The original view can span beyond the descriptor cap only if
        // every statically proven read still lies entirely under the cap.
        let cap = emit::CONSTANTS_REACH;
        let copy = Backing {
            len: cap + 64,
            width: cap + 64,
            ..COPY
        };
        let view = Published {
            end: BASE + cap,
            ..VIEW
        };
        let at = view.end - 20;
        assert_eq!(view.offset(SLOT, copy, at, 32, 20), Some((cap - 32) as u32));
        assert_eq!(view.offset(SLOT, copy, at, 32, 24), None);
    }

    #[test]
    fn no_rounding_into_a_partial_element_or_wrapping_a_base() {
        let copy = Backing { len: 35, ..COPY };
        let view = Published {
            end: BASE + 35,
            ..VIEW
        };
        assert_eq!(view.offset(SLOT, copy, BASE + 16, 19, 16), Some(16));
        assert_eq!(view.offset(SLOT, copy, BASE + 20, 16, 16), None);
        for gpu in [0, 4, u64::MAX - 15] {
            let copy = Backing { gpu, ..COPY };
            assert_eq!(VIEW.offset(SLOT, copy, BASE, 16, 16), None);
        }
        for start in [0, BASE + 2, u64::MAX - 31] {
            let copy = Backing { start, ..COPY };
            let view = Published {
                start,
                end: start.wrapping_add(copy.len),
                ..VIEW
            };
            let at = (start + 3) & !3;
            assert_eq!(view.offset(SLOT, copy, at, 16, 16), None);
        }
    }
}
