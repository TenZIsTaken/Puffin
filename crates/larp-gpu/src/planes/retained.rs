//! Private HUD descriptors for the opt-in queued present. The ordinary
//! ring is also written by other presenters. Never lease from that heap.
//! A recording holds one bitmap until HostList::reset, after retirement.

use super::{Binding, VIEWS};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Once, OnceLock};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

#[cfg(test)]
mod device;

const _: () = assert!(VIEWS == u64::BITS);
static OCCUPIED: AtomicU64 = AtomicU64::new(0);
static PAGE: OnceLock<Option<Page>> = OnceLock::new();

struct Claims<'a> {
    bank: &'a AtomicU64,
    mine: u64,
}

impl Claims<'_> {
    fn take(&mut self) -> Option<u32> {
        // No free bit means the shared private page is full. Never wrap,
        // even with more than 64 writes in the same command list.
        let before = self.bank.fetch_update(Ordering::AcqRel, Ordering::Acquire, |busy| {
            1u64.checked_shl((!busy).trailing_zeros()).map(|bit| busy | bit)
        }).ok()?;
        let index = (!before).trailing_zeros();
        self.mine |= 1u64 << index;
        Some(index)
    }
}

impl Drop for Claims<'_> {
    fn drop(&mut self) {
        if self.mine != 0 {
            self.bank.fetch_and(!self.mine, Ordering::Release);
        }
    }
}

struct Page {
    device: usize,
    heap: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    stride: u32,
}

// SAFETY: D3D12 heaps are free-threaded. Each descriptor has a single
// writer until the corresponding command list retires.
unsafe impl Send for Page {}
// SAFETY: as above, the shared page has immutable handle metadata.
unsafe impl Sync for Page {}

impl Page {
    fn make(device: &ID3D12Device) -> Option<Self> {
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        // SAFETY: the same heap type and dimensions as the ordinary pass.
        unsafe {
            let heap: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: VIEWS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            }).ok()?;
            let stride = device.GetDescriptorHandleIncrementSize(kind);
            let cpu = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            let gpu = heap.GetGPUDescriptorHandleForHeapStart().ptr;
            if stride == 0 || cpu == 0 || gpu == 0 {
                return None;
            }
            Some(Self { device: device.as_raw() as usize, heap, cpu, gpu, stride })
        }
    }

    fn binding(&self, device: &ID3D12Device, index: u32) -> Option<Binding> {
        if self.device != device.as_raw() as usize || index >= VIEWS {
            return None;
        }
        let delta = self.stride.checked_mul(index)?;
        Some((
            self.heap.clone(),
            D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu.checked_add(delta as usize)? },
            D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu.checked_add(u64::from(delta))? },
        ))
    }
}

pub(crate) struct Views {
    claims: Claims<'static>,
    // A rare surplus stays private to the same recording, and is
    // released by the very same retirement rule. No pages before use.
    spill: Vec<Page>,
    extra: u32,
}

impl Default for Views {
    fn default() -> Self {
        Self { claims: Claims { bank: &OCCUPIED, mine: 0 }, spill: Vec::new(), extra: 0 }
    }
}

fn spill_site(index: u32) -> (usize, u32) {
    ((index / VIEWS) as usize, index % VIEWS)
}

impl Views {
    pub(super) fn reserve(&mut self, device: &ID3D12Device) -> Result<Binding, &'static str> {
        let page = PAGE.get_or_init(|| Page::make(device)).as_ref().ok_or("private HUD heap")?;
        if let Some(index) = self.claims.take() {
            return page.binding(device, index).ok_or("private HUD heap binding");
        }
        let (page, index) = spill_site(self.extra);
        if page == self.spill.len() {
            self.spill.push(Page::make(device).ok_or("HUD spill allocation")?);
            static FIRST: Once = Once::new();
            FIRST.call_once(|| tracing::info!("present lease spill page required"));
        }
        self.extra = self.extra.checked_add(1).ok_or("HUD spill length")?;
        self.spill.get(page).and_then(|heap| heap.binding(device, index)).ok_or("HUD spill binding")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sixty_fifth_write_cannot_revise_a_live_descriptor() {
        let occupied = AtomicU64::new(0);
        let mut flight = Claims { bank: &occupied, mine: 0 };
        for i in 0..64 {
            assert_eq!(flight.take(), Some(i));
        }
        for _ in 0..3 {
            assert_eq!(flight.take(), None);
        }
        let mut another = Claims { bank: &occupied, mine: 0 };
        assert_eq!(another.take(), None);
        assert_eq!(occupied.load(Ordering::Acquire), u64::MAX);
        drop(flight);
        assert_eq!(another.take(), Some(0));
    }

    #[test]
    fn recycling_one_recording_never_frees_another_recordings_views() {
        let occupied = AtomicU64::new(0);
        let new = || Claims { bank: &occupied, mine: 0 };
        let (mut a, mut b, mut c) = (new(), new(), new());
        for i in 0..32 {
            assert_eq!(a.take(), Some(i * 2));
            assert_eq!(b.take(), Some(i * 2 + 1));
        }
        drop(b);
        for i in 0..32 {
            assert_eq!(c.take(), Some(i * 2 + 1));
        }
        assert_eq!(a.take(), None);
        drop(a);
        assert_eq!(c.take(), Some(0));
        drop(c);
        assert_eq!(occupied.load(Ordering::Acquire), 0);
    }

    #[test]
    fn overflow_uses_disjoint_private_pages() {
        for i in [0, 63, 64, 65, 127, 128, 129, u32::MAX] {
            let (page, slot) = spill_site(i);
            assert!(slot < VIEWS);
            assert_eq!(page as u64 * u64::from(VIEWS) + u64::from(slot), u64::from(i));
        }
    }
}
