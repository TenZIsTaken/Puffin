//! Rebase a fixed-offset raw root SRV inside its actual backing buffer.
//!
//! The shader keeps the ordinary root SRV and replaces the address bias
//! with one record word. No descriptor, memory or copy is created here.
//! The result is valid only for the same ordinary resolution and lifetime.

use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_FLAG_NONE,
    D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;

// A 1 GiB stride covers normal scratch, FED and upload buffers with one
// root. Even the largest allowed 64 KiB tail at the last DWORD of a page
// fits a positive i32 byte displacement. Page boundaries are relative to
// the start of this buffer, never to the process GPU address space.
const STRIDE: u64 = 1 << 30;
const MAX_READ: u32 = 1 << 16;
const _: () = assert!(STRIDE + MAX_READ as u64 <= i32::MAX as u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Page {
    /// Actual value to send to the selected root SRV (and its setter cache).
    pub(crate) base: u64,
    /// Byte offset in the record, including the ordinary bias exactly once.
    pub(crate) offset: u32,
}

/// These mirror the ordinary resolver's keys. A FED pad and a staged
/// descriptor can have the same integers but never share a receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Key {
    Fed((u64, u32, u32)),    // title address, view length, maximum load end
    Staged((u32, u32, u32)), // descriptor id, generation, maximum load end
}

/// Only snapshots that the original resolver invalidates on GPU writes
/// use the additional indirect epoch. Direct addresses continue to name
/// the same resource as its contents change.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Epoch {
    Live((u64, u64, u64, u64)),
    Snapshot((u64, u64, u64, u64, u64)),
}

impl Epoch {
    fn bank(self) -> usize {
        usize::from(matches!(self, Self::Snapshot(_)))
    }
}

#[derive(Default)]
struct Bank {
    epoch: Option<Epoch>,
    pages: crate::host::FastMap<Key, ((u64, u32), Page)>,
}

/// A bounded, recording-local supplement to the ordinary caches. Look up
/// only after the corresponding ordinary hit, and never rebuild from its
/// GPU address. Entries first encountered without proof keep falling back.
/// No COM reference or pointer escapes the original binding.
#[derive(Default)]
pub(super) struct Cache(Option<Box<[Bank; 2]>>);

const LIMIT: usize = 256;
// Ordinary misses can make a later selected lookup a permanent cache hit.
// Record their proof too, but reserve the last quarter for selected misses.
// Each bank has its own budget and is replenished by its ordinary epoch.
const SEED_LIMIT: usize = LIMIT * 3 / 4;

impl Cache {
    pub(super) fn clear(&mut self) {
        self.0 = None;
    }

    pub(super) fn get(&self, epoch: Epoch, key: Key, binding: (u64, u32)) -> Option<Page> {
        let bank = &self.0.as_ref()?[epoch.bank()];
        if bank.epoch != Some(epoch) {
            return None;
        }
        let &(actual, page) = bank.pages.get(&key)?;
        (binding == actual).then_some(page)
    }

    /// Only call on an ordinary cache fill, while its real owner is in hand.
    /// The ordinary keys have no stage or selector, so even an unrelated
    /// first use of a descriptor can supply a later selected lookup. Never
    /// seed on an ordinary hit or an uncached direct resolution.
    #[inline]
    pub(super) fn for_fill<'a>(
        &self,
        epoch: Epoch,
        max_bytes: u32,
        selected: Option<&'a mut Option<Page>>,
        spare: &'a mut Option<Page>,
    ) -> Option<&'a mut Option<Page>> {
        selected.or_else(|| {
            let wanted = crate::pipeline::host::draw_record::page_size_requested(max_bytes);
            self.seed(epoch, max_bytes, wanted, spare)
        })
    }

    fn seed<'a>(
        &self,
        epoch: Epoch,
        max_bytes: u32,
        enabled: bool,
        spare: &'a mut Option<Page>,
    ) -> Option<&'a mut Option<Page>> {
        if !enabled || !(4..=MAX_READ).contains(&max_bytes) || !max_bytes.is_multiple_of(4) {
            return None;
        }
        if let Some(banks) = &self.0 {
            let bank = &banks[epoch.bank()];
            if bank.epoch == Some(epoch) && bank.pages.len() >= SEED_LIMIT {
                return None;
            }
        }
        // A failed card allocation can return without producing any proof.
        *spare = None;
        Some(spare)
    }

    pub(super) fn put(&mut self, epoch: Epoch, key: Key, binding: (u64, u32), proof: Option<Page>) {
        let Some(page) = proof else {
            if let Some(banks) = &mut self.0 {
                banks[epoch.bank()].pages.remove(&key);
            }
            return;
        };
        let bank = &mut self.0.get_or_insert_with(Default::default)[epoch.bank()];
        if bank.epoch != Some(epoch) {
            bank.pages.clear();
            bank.epoch = Some(epoch);
        }
        // The corresponding ordinary entries cannot be resolved again until
        // invalidation. Overflow must not evict their only receipts. A selected
        // miss still uses its current proof even if we cannot retain it.
        if bank.pages.len() < LIMIT || bank.pages.contains_key(&key) {
            bank.pages.insert(key, (binding, page));
        }
    }
}

/// `start` is the first readable byte relative to `resource`. `len` is
/// the guaranteed readable extent there, **not** an unchecked title length,
/// slab capacity or the bytes left in the parent allocation. For a padded
/// copy, pass its actual destination and the complete initialized extent,
/// including just the guaranteed zero tail. `gpu` and `bias` are the exact
/// ordinary aligned root and byte bias. `max_bytes` is the compiler-proved
/// exclusive upper byte bound including the last active lane, before bias.
///
/// Call during the ordinary resolution, after ordering and holding the
/// actual source or padded destination. That caller owns its alias, access,
/// residency and lifetime proofs through the final submission. A borrowed
/// resource is sufficient for this check. Never recover it from a GPU VA.
/// Cache only with that same binding and its invalidation epochs.
pub(crate) fn resolve(
    resource: &ID3D12Resource,
    start: u64,
    len: u64,
    gpu: u64,
    bias: u32,
    max_bytes: u32,
) -> Option<Page> {
    // SAFETY: the borrowed COM reference is live for both queries. Only
    // request a GPU VA for an accepted buffer.
    let desc = unsafe { resource.GetDesc() };
    let width = readable_width(&desc)?;
    let owner = unsafe { resource.GetGPUVirtualAddress() };
    checked(owner, width, start, len, gpu, bias, max_bytes)
}

fn readable_width(d: &D3D12_RESOURCE_DESC) -> Option<u64> {
    // Ordinary uploads, scratch and device-local raw buffers. In
    // particular, refuse DENY_SHADER_RESOURCE, acceleration structures
    // and unknown flags even if their numerical addresses look usable.
    (d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER
        && d.Width != 0
        && d.Height == 1
        && d.DepthOrArraySize == 1
        && d.MipLevels == 1
        && d.Format == DXGI_FORMAT_UNKNOWN
        && d.SampleDesc.Count == 1
        && d.SampleDesc.Quality == 0
        && d.Layout == D3D12_TEXTURE_LAYOUT_ROW_MAJOR
        && (d.Flags == D3D12_RESOURCE_FLAG_NONE
            || d.Flags == D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS))
        .then_some(d.Width)
}

fn checked(
    owner: u64,
    width: u64,
    start: u64,
    len: u64,
    gpu: u64,
    bias: u32,
    max_bytes: u32,
) -> Option<Page> {
    if owner == 0
        || !owner.is_multiple_of(16)
        || gpu < owner
        || !gpu.is_multiple_of(16)
        || !matches!(bias, 0 | 4 | 8 | 12)
        || !(4..=MAX_READ).contains(&max_bytes)
        || !max_bytes.is_multiple_of(4)
    {
        return None;
    }
    let need = u64::from(max_bytes.max(16));
    let end = owner.checked_add(width)?;
    let first = gpu.checked_add(u64::from(bias))?;
    if need > len || start.checked_add(len)? > width || owner.checked_add(start)? != first {
        return None;
    }

    let page = start & !(STRIDE - 1);
    let base = owner.checked_add(page)?;
    let offset = u32::try_from(start - page).ok()?;
    let through = u64::from(offset).checked_add(need)?;
    // A read may cross a stride boundary. The stride only selects the
    // anchor. Both the ordinary suballocation and the containing resource
    // must cover every byte through the end of the final DWORD.
    if through > i32::MAX as u64
        || base > gpu
        || base.checked_add(u64::from(offset))? != first
        || base.checked_add(through)? > end
    {
        return None;
    }
    Some(Page { base, offset })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32_TYPELESS, DXGI_SAMPLE_DESC};

    // Intentionally not a multiple of STRIDE. Rounding the absolute VA
    // down would leave this resource.
    const OWNER: u64 = 0x12_0013_0000;

    #[test]
    fn cached_page_requires_same_resolution_binding_and_epoch() {
        let mut cache = Cache::default();
        let live = Epoch::Live((2, 3, 5, 7));
        let pad = Epoch::Snapshot((2, 3, 11, 5, 7));
        let fed = Key::Fed((41, 12, 16));
        let staged = Key::Staged((41, 12, 16));
        let binding = (OWNER, 0);
        let proof = checked(OWNER, 16, 0, 16, OWNER, 0, 16).unwrap();
        cache.put(live, fed, binding, None);
        assert!(cache.0.is_none());
        cache.put(live, fed, binding, Some(proof));
        assert_eq!(cache.get(live, fed, binding), Some(proof));
        // Matching VA, source key, or even both are insufficient.
        assert_eq!(cache.get(pad, fed, binding), None);
        assert_eq!(cache.get(live, staged, binding), None);
        assert_eq!(cache.get(live, fed, (OWNER, 4)), None);
        assert_eq!(cache.get(live, fed, (OWNER + 16, 0)), None);
        assert_eq!(cache.get(live, Key::Fed((41, 8, 16)), binding), None);
        assert_eq!(cache.get(live, Key::Fed((41, 12, 20)), binding), None);
        cache.put(pad, staged, binding, Some(proof));
        assert_eq!(cache.get(pad, staged, binding), Some(proof));
        assert_eq!(cache.get(pad, Key::Staged((41, 13, 16)), binding), None);
        for key in [(9, 3, 5, 7), (2, 4, 5, 7), (2, 3, 6, 7), (2, 3, 5, 8)] {
            let (list, refresh, seq, emptied) = key;
            assert_eq!(cache.get(Epoch::Live(key), fed, binding), None);
            let epoch = Epoch::Snapshot((list, refresh, 11, seq, emptied));
            assert_eq!(cache.get(epoch, staged, binding), None);
        }
        let next = Epoch::Snapshot((2, 3, 12, 5, 7));
        assert_eq!(cache.get(next, staged, binding), None);
        cache.put(next, fed, binding, Some(proof));
        assert_eq!(cache.get(pad, staged, binding), None);
        assert_eq!(cache.get(live, fed, binding), Some(proof));
        cache.put(live, fed, binding, None);
        assert_eq!(cache.get(live, fed, binding), None);
        assert_eq!(cache.get(next, fed, binding), Some(proof));
        cache.clear();
        assert_eq!(cache.get(next, fed, binding), None);
    }

    #[test]
    fn unselected_first_fill_can_serve_a_later_selector_but_not_a_different_snapshot() {
        let mut cache = Cache::default();
        let live = Epoch::Live((2, 3, 5, 7));
        let pad = Epoch::Snapshot((2, 3, 11, 5, 7));
        let next = Epoch::Snapshot((2, 3, 12, 5, 7));
        let mut spare = None;
        assert!(cache.seed(live, 16, false, &mut spare).is_none());
        for bad in [0, 2, 7, 15, MAX_READ + 4] {
            assert!(cache.seed(live, bad, true, &mut spare).is_none());
        }
        assert!(cache.0.is_none());

        for (epoch, key, bias) in [
            (live, Key::Staged((17, 2, 32)), 12),
            (live, Key::Fed((91, 4, 32)), 0),
            (pad, Key::Staged((18, 2, 32)), 0),
            (pad, Key::Fed((92, 4, 32)), 0),
        ] {
            let gpu = OWNER + 16;
            let binding = (gpu, bias);
            let out = cache.seed(epoch, 32, true, &mut spare).unwrap();
            assert!(out.is_none());
            *out = checked(OWNER, 64, 16 + u64::from(bias), 32, gpu, bias, 32);
            let proof = (*out).unwrap();
            cache.put(epoch, key, binding, *out);
            // No stage, slot or entry is part of the ordinary descriptor key.
            assert_eq!(cache.get(epoch, key, binding), Some(proof));
            assert_eq!(cache.get(next, key, binding), None);
            assert_eq!(cache.get(epoch, key, (gpu + 16, bias)), None);
        }
        // The next ordinary card fill can fail. Its local slot must not
        // inherit any previous receipt, even for an identical GPU address.
        let refused = cache.seed(next, 32, true, &mut spare).unwrap();
        assert!(refused.is_none());
        let key = Key::Fed((92, 4, 32));
        cache.put(next, key, (OWNER + 16, 0), *refused);
        assert_eq!(cache.get(next, key, (OWNER + 16, 0)), None);
    }

    #[test]
    fn receipt_pressure_preserves_hits_and_reserves_space_for_selected_misses() {
        let mut cache = Cache::default();
        let epoch = Epoch::Live((2, 3, 5, 7));
        let key = |i| Key::Staged((i, 12, 16));
        let binding = (OWNER, 4);
        let proof = checked(OWNER, 64, 4, 16, OWNER, 4, 16);
        assert!(proof.is_some());
        let mut spare = None;
        for i in 0..SEED_LIMIT as u32 {
            let out = cache.seed(epoch, 16, true, &mut spare).unwrap();
            *out = proof;
            cache.put(epoch, key(i), binding, *out);
        }
        assert!(cache.seed(epoch, 16, true, &mut spare).is_none());
        // Selected misses retain current output even when the cache is full.
        for i in SEED_LIMIT as u32..=LIMIT as u32 {
            let mut selected = None;
            let out = cache.for_fill(epoch, 16, Some(&mut selected), &mut spare).unwrap();
            *out = proof;
            cache.put(epoch, key(i), binding, *out);
            assert_eq!(selected, proof);
        }
        assert_eq!(cache.get(epoch, key(LIMIT as u32), binding), None);
        for i in 0..LIMIT as u32 {
            assert_eq!(cache.get(epoch, key(i), binding), proof);
        }
        // The other bank and the next ordinary epoch have independent budgets.
        let pad = Epoch::Snapshot((2, 3, 11, 5, 7));
        assert!(cache.seed(pad, 16, true, &mut spare).is_some());
        let next = Epoch::Live((2, 4, 5, 7));
        assert!(cache.seed(next, 16, true, &mut spare).is_some());
        cache.put(next, key(1), binding, proof);
        assert_eq!(cache.get(epoch, key(0), binding), None);
        assert_eq!(cache.get(next, key(0), binding), None);
        assert_eq!(cache.get(next, key(1), binding), proof);
    }

    #[test]
    fn exact_buffer_shape_and_srv_access_are_required() {
        let good = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: 2048,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        assert_eq!(readable_width(&good), Some(2048));
        let uav = D3D12_RESOURCE_DESC {
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..good
        };
        assert_eq!(readable_width(&uav), Some(2048));
        for bad in [
            D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                ..good
            },
            D3D12_RESOURCE_DESC { Width: 0, ..good },
            D3D12_RESOURCE_DESC { Height: 2, ..good },
            D3D12_RESOURCE_DESC {
                DepthOrArraySize: 2,
                ..good
            },
            D3D12_RESOURCE_DESC {
                MipLevels: 0,
                ..good
            },
            D3D12_RESOURCE_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ..good
            },
            D3D12_RESOURCE_DESC {
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 2,
                    Quality: 0,
                },
                ..good
            },
            D3D12_RESOURCE_DESC {
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 1,
                },
                ..good
            },
            D3D12_RESOURCE_DESC {
                Layout: Default::default(),
                ..good
            },
            D3D12_RESOURCE_DESC {
                Flags: D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE,
                ..good
            },
        ] {
            assert_eq!(readable_width(&bad), None);
        }
    }

    #[test]
    fn same_address_for_every_lane_every_bias_and_wide_resources() {
        for anchor in [0, STRIDE, 4 * STRIDE, 9 * STRIDE] {
            for relative in [0, 256, STRIDE - 16] {
                let gpu = OWNER + anchor + relative;
                for bias in [0, 4, 8, 12] {
                    let start = anchor + relative + u64::from(bias);
                    // Actual reviewed PS bounds, plus smallest and largest tails.
                    for bytes in [4, 16, 552, 624, 632, 1572, 1736, MAX_READ] {
                        let len = u64::from(bytes.max(16));
                        let page =
                            checked(OWNER, start + len, start, len, gpu, bias, bytes).unwrap();
                        assert_eq!(page.base, OWNER + anchor);
                        assert_eq!(u64::from(page.offset), relative + u64::from(bias));
                        for lane in (0..bytes).step_by(4) {
                            assert_eq!(
                                page.base + u64::from(page.offset + lane),
                                gpu + u64::from(bias + lane)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn exact_visible_tail_and_physical_owner_are_independent() {
        let gpu = OWNER + 256;
        // Scratch contains only 12 title bytes followed by four zeroes.
        assert!(checked(OWNER, 4096, 256, 12, gpu, 0, 16).is_none());
        assert!(checked(OWNER, 4096, 256, 16, gpu, 0, 16).is_some());
        assert!(checked(OWNER, 4096, 256, 16, gpu, 0, 20).is_none());
        assert!(checked(OWNER, 4096, 256, 15, gpu, 0, 4).is_none());
        assert!(checked(OWNER, 271, 256, 16, gpu, 0, 16).is_none());
        assert!(checked(OWNER, 272, 256, 17, gpu, 0, 16).is_none());
        assert!(checked(OWNER, 272, 256, 16, gpu, 0, 16).is_some());
        for bytes in [0, 1, 3, 6, 15, 17, MAX_READ + 4, u32::MAX] {
            assert!(checked(OWNER, STRIDE, 256, STRIDE - 256, gpu, 0, bytes).is_none());
        }
    }

    #[test]
    fn malformed_alignment_wrong_resource_and_wrap_are_refused() {
        for bias in 0..=20 {
            let at = 32 + u64::from(bias);
            assert_eq!(
                checked(OWNER, 128, at, 16, OWNER + 32, bias, 16).is_some(),
                matches!(bias, 0 | 4 | 8 | 12)
            );
        }
        let top = u64::MAX - 15;
        for (buffer, width, start, len, gpu, bias) in [
            (0, 256, 0, 16, 0, 0),
            (OWNER, 256, 0, 16, 0, 0),
            (OWNER + 4, 256, 0, 16, OWNER + 4, 0),
            (OWNER, 256, 12, 16, OWNER + 4, 8),
            (OWNER, 256, 12, 16, OWNER, 4),
            (OWNER, 256, 0, 16, OWNER - 16, 0),
            (OWNER, 256, 0, 16, OWNER + 16, 0),
            (OWNER, 256, 16, u64::MAX, OWNER + 16, 0),
            (OWNER, 256, top, 16, OWNER, 0),
            (OWNER, u64::MAX, 0, 16, OWNER, 0),
            (top, 16, 0, 16, top, 0),
            (OWNER, 256, 0, 16, top, 12),
        ] {
            assert_eq!(checked(buffer, width, start, len, gpu, bias, 16), None);
        }
    }
}
